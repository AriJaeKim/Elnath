//! A client holds no simulation. It submits intents and reads what the server
//! replicates to it.
use crate::{
    Ordered, OwnerLedgerDelta, OwnerState, OwnerTickAck, Pose, Submit, TICK, Who, WorldInstanceId,
    ZoneServer, ZoneStamp, newer, newer_tick, protocol,
};
use bevy_app::{App, Update};
use bevy_ecs::prelude::*;
use elnath_core::PositionMm;
use elnath_sim::{ActorAction, RegionIntent};
use lightyear::crossbeam::CrossbeamIo;
use lightyear::prelude::client::*;
use lightyear::prelude::*;
use lightyear::transport::channel::ChannelKind;
use serde::Serialize;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

#[derive(PartialEq, Eq)]
enum Server {
    Udp(SocketAddr),
    Saved(std::path::PathBuf),
    Local(bevy_ecs::world::WorldId),
}

/// Stable across region crossings and token renewal. The peer is the ID
/// negotiated by netcode, never the link entity or a token nonce.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RetryTarget {
    seed: Option<u64>,
    world_id: WorldInstanceId,
    actor: PeerId,
    slot: u16,
}

/// The newest world generation a client knew when it sent a submission.
type SentAt = u64;

/// This client's connection and the latest owner-only state from the server.
#[derive(Resource, Default)]
pub struct Owner {
    pub state: Option<OwnerState>,
    /// Latest compact tick/combat acknowledgement received from the server.
    pub last_ack: Option<OwnerTickAck>,
    /// Newest submission whose every effect is in `state`. Only messages on
    /// `Ordered` move it: they arrive after each earlier ledger change, while an
    /// unreliable acknowledgement in `state.seq` can overtake the pack.
    pub settled: Option<u32>,
    link: Option<Entity>,
    /// `leave` was called on `link`. What still arrives on it is ignored.
    left: bool,
    server: Option<Server>,
    /// This link's target and newest submission number. The server's first
    /// message sets both.
    seat: Option<(RetryTarget, u32)>,
    /// The latest submission outlives its link only on the same server.
    last: Option<(RetryTarget, SentAt, Submit)>,
    /// Newest generation of the world that this link has reported.
    generation: u64,
    /// Movement can beat the ordered crossing. Never apply its coordinates
    /// until the ledger establishes the next region's frame.
    pending_ack: Option<OwnerTickAck>,
    /// Last accepted `Ordered` ack on this link (updated on ledger deltas and
    /// reliable `OWNER_KEEPALIVE_TICKS` / settlement acks). Keeps the 16-bit
    /// wrapping tick reference fresh across long dwells while rejecting
    /// replayed crossings after the 3-bit `region_epoch` wraps every 8 crossings.
    last_ordered_ack: Option<OwnerTickAck>,
    /// 3-bit region crossing epoch matching the server's `Seat::region_epoch`.
    region_epoch: u8,
}

/// Reliable keepalives keep the wrapping tick within half-range. While
/// paused, a submission or its hold countdown can advance on the same tick.
fn advances(ack: &OwnerTickAck, previous: &OwnerTickAck) -> bool {
    newer_tick(ack.tick(), previous.tick())
        || (ack.tick() == previous.tick()
            && (newer(ack.seq(), previous.seq())
                || (ack.seq() == previous.seq() && ack.remaining() < previous.remaining())))
}

impl Owner {
    /// Lightyear checks authenticated traffic (including keepalives) against
    /// the connect token's timeout, even when the simulation is paused.
    /// A handshake in progress or a missing pose is not a disconnect.
    pub fn disconnected(client: &App) -> bool {
        let world = client.world();
        let owner = world.resource::<Self>();
        owner.left
            || owner.link.is_none_or(|link| {
                world.get_entity(link).is_err() || world.get::<Disconnected>(link).is_some()
            })
    }

    /// Forget the seat of a link that ended. The link stays, so its disconnect
    /// packets are still sent, and `last` stays for `resend` on the next one.
    fn unseat(&mut self) {
        (
            self.state,
            self.seat,
            self.last_ack,
            self.settled,
            self.pending_ack,
            self.last_ordered_ack,
            self.region_epoch,
        ) = (None, None, None, None, None, None, 0);
    }

    /// Record an `Ordered` message about submission `seq`. While that one still
    /// runs, only those before it are over.
    fn settle(&mut self, seq: u32, remaining: u16) {
        let over = if remaining == 0 {
            seq
        } else {
            seq.wrapping_sub(1)
        };
        // Each message type has its own inbox, so one can be read late.
        if self.settled.is_none_or(|old| newer(over, old)) {
            self.settled = Some(over);
        }
    }

    pub(crate) fn apply_ledger_delta(&mut self, delta: OwnerLedgerDelta) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let region_changed = (delta.dirty & crate::ledger_dirty::REGION) != 0;
        let expected_epoch = if region_changed {
            (self.region_epoch + 1) & 0x07
        } else {
            self.region_epoch
        };
        if delta.ack.region_epoch() != expected_epoch {
            return;
        }
        if region_changed {
            // Without its plot sites, the new region would show the old ones.
            let (Some(Some(next_region)), Some(_)) = (delta.region, &delta.plot_sites) else {
                return;
            };
            if state
                .region
                .is_some_and(|current| current.seed != next_region.seed || current == next_region)
            {
                return;
            }
            if self
                .last_ordered_ack
                .as_ref()
                .is_some_and(|prev| advances(prev, &delta.ack))
            {
                return;
            }
            if self
                .settled
                .is_some_and(|settled| newer(settled, delta.ack.seq()))
            {
                return;
            }
        }
        let skills_changed = (delta.dirty & crate::ledger_dirty::SKILLS) != 0;
        delta.apply_ledger(state);
        self.settle(delta.ack.seq(), delta.ack.remaining());
        if region_changed {
            // The ordered crossing establishes a new coordinate frame. Even
            // an equal tick needs its new body, without travel between regions.
            self.region_epoch = expected_epoch;
            self.last_ordered_ack = Some(delta.ack);
            self.last_ack = None;
        } else if self
            .last_ordered_ack
            .as_ref()
            .is_none_or(|old| advances(&delta.ack, old))
        {
            self.last_ordered_ack = Some(delta.ack);
        }
        self.apply_ack(delta.ack, region_changed || skills_changed);
        if region_changed && let Some(ack) = self.pending_ack.take() {
            self.apply_ack(ack, false);
        }
    }

    pub(crate) fn apply_tick_ack(&mut self, ack: OwnerTickAck) {
        if ack.region_epoch() == ((self.region_epoch + 1) & 0x07) {
            if self.state.is_some()
                && self
                    .pending_ack
                    .as_ref()
                    .is_none_or(|old| advances(&ack, old))
            {
                self.pending_ack = Some(ack);
            }
            return;
        }
        self.apply_ack(ack, false);
    }

    /// Apply an `OwnerTickAck` received on the reliable `Ordered` channel
    /// (keepalive or settlement), advancing the ordered tick reference and
    /// submission settlement alongside the ack itself.
    pub(crate) fn apply_ordered_tick_ack(&mut self, ack: OwnerTickAck) {
        self.apply_tick_ack(ack);
        if self.state.is_some() {
            if ack.region_epoch() == self.region_epoch
                && self
                    .last_ordered_ack
                    .as_ref()
                    .is_none_or(|old| advances(&ack, old))
            {
                self.last_ordered_ack = Some(ack);
            }
            self.settle(ack.seq(), ack.remaining());
        }
    }

    fn apply_ack(&mut self, ack: OwnerTickAck, authoritative_stride: bool) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if ack.region_epoch() != self.region_epoch {
            return;
        }
        if let Some(old) = &self.last_ack
            && !advances(&ack, old)
        {
            return;
        }
        if authoritative_stride {
            ack.apply_without_stride(state);
        } else {
            ack.apply(state);
        }
        self.last_ack = Some(ack);
    }
}

type OwnerInboxes<'w> = (
    &'w NetcodeClient,
    Option<&'w mut MessageReceiver<OwnerState>>,
    Option<&'w mut MessageReceiver<OwnerLedgerDelta>>,
    Option<&'w mut MessageReceiver<OwnerTickAck>>,
);

fn receive(
    mut owner: ResMut<Owner>,
    mut inboxes: Query<OwnerInboxes<'_>>,
    ended: Query<(), With<Disconnected>>,
    stamps: Query<&ZoneStamp, With<Remote>>,
) {
    let Some(link) = owner.link else {
        return;
    };
    if owner.left || ended.contains(link) {
        if owner.state.is_some() || owner.seat.is_some() {
            owner.unseat();
        }
        return;
    }
    let Ok((netcode, full_inbox, delta_inbox, ack_inbox)) = inboxes.get_mut(link) else {
        return;
    };
    if let Some(mut full_inbox) = full_inbox
        && let Some(state) = full_inbox.receive().last()
    {
        let target = RetryTarget {
            seed: state.region.map(|id| id.seed),
            world_id: state.world_id,
            actor: netcode.id(),
            slot: state.slot,
        };
        if owner.seat.is_none_or(|(previous, _)| previous != target) {
            owner.seat = Some((target, state.seq));
        }
        owner.generation = state.world_generation;
        owner.settled = None;
        owner.settle(state.seq, state.remaining);
        owner.state = Some(state);
        owner.last_ack = None;
        owner.pending_ack = None;
        owner.last_ordered_ack = None;
        owner.region_epoch = 0;
    }
    if let Some(mut delta_inbox) = delta_inbox {
        for delta in delta_inbox.receive() {
            owner.apply_ledger_delta(delta);
        }
    }
    if let Some(mut ack_inbox) = ack_inbox {
        for message in ack_inbox.receive_with_tick() {
            let ack = message.data;
            // The deltas sent before it were applied above.
            if message.channel_kind == ChannelKind::of::<Ordered>() {
                owner.apply_ordered_tick_ack(ack);
            } else {
                owner.apply_tick_ack(ack);
            }
        }
    }
    // Checkpoints move the generation on after the first message.
    if let Some((target, _)) = owner.seat {
        let same = stamps.iter().filter(|s| s.world_id == target.world_id);
        if let Some(newest) = same.map(|s| s.world_generation).max()
            && newest > owner.generation
        {
            owner.generation = newest;
        }
    }
}

/// A headless client. Add a runner, or call `finish`, `cleanup` and then
/// `update` by hand.
pub fn client() -> App {
    let mut app = App::new();
    app.add_plugins(bevy_state::app::StatesPlugin)
        .add_plugins(ClientPlugins {
            tick_duration: TICK,
        });
    protocol(&mut app);
    app.init_resource::<Owner>().add_systems(Update, receive);
    app
}

/// `io` builds the transport for the server address inside the token.
fn connect<B: Bundle>(
    client: &mut App,
    auth: Authentication,
    io: impl FnOnce(SocketAddr) -> B,
    local: Option<Server>,
) -> Result<(), String> {
    let netcode = NetcodeClient::new(auth, NetcodeConfig::default())
        .map_err(|error| format!("Connect token refused: {error}"))?;
    let target = netcode.inner.server_addr();
    let io = io(target);
    let server = local.unwrap_or(Server::Udp(target));
    let world = client.world_mut();
    if let Some(old) = world.resource_mut::<Owner>().link.take() {
        world.despawn(old);
    }
    let link = world.spawn((netcode, ReplicationReceiver, io)).id();
    world.trigger(Connect { entity: link });
    let mut owner = world.resource_mut::<Owner>();
    *owner = Owner {
        link: Some(link),
        last: owner
            .last
            .filter(|_| owner.server.as_ref() == Some(&server)),
        server: Some(server),
        ..Default::default()
    };
    Ok(())
}

/// Connect to a server in the same process over a channel pair. The server
/// must have been built without a listen address.
pub fn join_local(client: &mut App, server: &mut App, auth: Authentication) -> Result<(), String> {
    let (ours, theirs) = CrossbeamIo::new_pair();
    let world = server.world_mut();
    let endpoint = world.resource::<ZoneServer>().endpoint();
    let mirror = world
        .spawn((LinkOf { endpoint }, Link::default(), theirs))
        .id();
    world.trigger(LinkStart { entity: mirror });
    let local = crate::persistence::seat_numbers::local_zone_path(world)
        .map_or_else(|| Server::Local(world.id()), Server::Saved);
    connect(client, auth, |_| ours, Some(local))
}

/// The local address, on any free port, for a UDP socket that talks to `target`.
/// A loopback target gets a loopback socket: Windows Defender Firewall prompts
/// for every new executable that binds a wildcard address.
fn local_bind_addr(target: SocketAddr) -> SocketAddr {
    let ip: IpAddr = match (target.is_ipv4(), target.ip().is_loopback()) {
        (true, true) => Ipv4Addr::LOCALHOST.into(),
        (true, false) => Ipv4Addr::UNSPECIFIED.into(),
        (false, true) => Ipv6Addr::LOCALHOST.into(),
        (false, false) => Ipv6Addr::UNSPECIFIED.into(),
    };
    SocketAddr::new(ip, 0)
}

/// Connect over UDP to the server address inside the token.
pub fn join_udp(client: &mut App, auth: Authentication) -> Result<(), String> {
    let io = |target| (UdpIo::default(), LocalAddr(local_bind_addr(target)));
    connect(client, auth, io, None)
}

/// Tell the server this client is going. A named seat stays reserved for its id,
/// an open one for `OPEN_SEAT_HOLD_TICKS`. Until the next join, `submit` and
/// `resend` return `None` and `ZoneView::read` is empty.
pub fn leave(client: &mut App) {
    let world = client.world_mut();
    if let Some(link) = world.resource::<Owner>().link
        && world.get::<Disconnected>(link).is_none()
    {
        world.trigger(Disconnect { entity: link });
    }
    let mut owner = world.resource_mut::<Owner>();
    owner.left = true;
    owner.unseat();
}

/// Ask the server to apply `intent` for `ticks` ticks, replacing any earlier
/// submission. Returns the sequence number `OwnerState` will echo, or `None`
/// before the server's first message on this link.
pub fn submit(client: &mut App, intent: RegionIntent, ticks: u16) -> Option<u32> {
    let (_, seq) = client.world().resource::<Owner>().seat?;
    let seq = seq.wrapping_add(1);
    send(client, Submit { seq, intent, ticks })
}

/// Repeat the latest submission under its old number after a reconnect whose
/// reply was lost. The server ignores it if it already ran. Returns `None`
/// before the server's first message, without a submission, or if the server,
/// persistent world, authenticated actor or seat differs. It also returns
/// `None` if the world is older than when the submission was sent, because an
/// undetected backup would run it a second time.
///
/// This holds across a restart of a server that saves its zone. One that
/// crashed goes back to its last checkpoint, and runs the submission again only
/// if that checkpoint does not contain it.
pub fn resend(client: &mut App) -> Option<u32> {
    let owner = client.world().resource::<Owner>();
    let ((target, _), (sent_to, sent_at, submit)) = (owner.seat?, owner.last?);
    // The first message of this link, not a stamp that an older one left behind.
    let rejoined_at = owner.state.as_ref()?.world_generation;
    if target.seed.is_none() || target != sent_to || rejoined_at < sent_at {
        return None;
    }
    send(client, submit)
}

fn send(client: &mut App, submit: Submit) -> Option<u32> {
    let world = client.world_mut();
    let owner = world.resource::<Owner>();
    let (link, (target, newest)) = (owner.link?, owner.seat?);
    // The link can end before `receive` has seen it.
    if world.get::<Disconnected>(link).is_some() {
        return None;
    }
    world
        .get_mut::<MessageSender<Submit>>(link)?
        .send::<Ordered>(submit);
    let mut owner = world.resource_mut::<Owner>();
    if newer(submit.seq, newest) {
        owner.seat = Some((target, submit.seq));
    }
    owner.last = Some((target, owner.generation, submit));
    Some(submit.seq)
}

/// Everything this client currently knows about the zone. Empty without a link.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ZoneView {
    pub stamp: Option<ZoneStamp>,
    /// Bodies inside this client's area of interest.
    pub poses: BTreeMap<Who, PositionMm>,
    /// What the players among `poses` are doing in a fight. A body seen for the
    /// first time, or again, starts a new baseline for `seq` and `contacts`.
    pub actions: BTreeMap<Who, ActorAction>,
    pub owner: Option<OwnerState>,
}

#[derive(Serialize)]
struct Shared<'a>(&'a Option<ZoneStamp>, Vec<(&'a Who, &'a PositionMm)>);

impl ZoneView {
    pub fn read(client: &mut App) -> Self {
        if Owner::disconnected(client) {
            return Self::default();
        }
        let world = client.world_mut();
        let mut stamps = world.query_filtered::<&ZoneStamp, With<Remote>>();
        let mut bodies =
            world.query_filtered::<(&Who, &Pose, Option<&ActorAction>), With<Remote>>();
        // The ordered owner channel and replicated components can arrive
        // separately. Never interpret another region's local pose here.
        let owner = world.resource::<Owner>().state.clone();
        let region = owner.as_ref().and_then(|o| o.region).map(|id| [id.x, id.z]);
        let (mut poses, mut actions) = (BTreeMap::new(), BTreeMap::new());
        for (who, pose, action) in bodies.iter(world) {
            if Some(pose.1) != region {
                continue;
            }
            poses.insert(*who, pose.0);
            if let Some(action) = action {
                actions.insert(*who, *action);
            }
        }
        Self {
            stamp: stamps.iter(world).next().cloned(),
            poses,
            actions,
            owner,
        }
    }
    /// This client's own body, once the server has seated and replicated it.
    pub fn me(&self) -> Option<PositionMm> {
        let slot = self.owner.as_ref()?.slot;
        self.poses.get(&Who::Actor(slot)).copied()
    }
    /// BLAKE3 of the stamp and the visible poses. Owner state is left out, so
    /// two clients with the same area of interest agree. `actions` are left out
    /// too, which keeps the digest what it was before Protocol 15.
    pub fn digest(&self) -> serde_json::Result<String> {
        elnath_core::digest(&Shared(&self.stamp, self.poses.iter().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger_dirty;
    use elnath_core::{ItemKind, RegionId};
    use elnath_sim::PlotSiteView;

    const TARGET: RetryTarget = RetryTarget {
        seed: Some(8),
        world_id: WorldInstanceId::from_bytes([1; 16]),
        actor: PeerId::Netcode(1),
        slot: 0,
    };

    #[test]
    fn a_loopback_target_binds_a_loopback_socket() {
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = server.local_addr().unwrap();
        let token = crate::loopback_token(None, 1).unwrap();
        let auth = crate::credentials(target, [7; 32], &token).unwrap();
        let mut app = client();
        app.finish();
        app.cleanup();
        join_udp(&mut app, auth).unwrap();
        app.world_mut().flush();
        let link = app.world().resource::<Owner>().link.unwrap();
        // Lightyear binds exactly this address, then marks the link.
        assert!(app.world().get::<Linked>(link).is_some());
        let requested = app.world().get::<LocalAddr>(link).unwrap().0;
        assert_eq!(requested, local_bind_addr(target));
        let bound = std::net::UdpSocket::bind(requested).unwrap();
        let bound = bound.local_addr().unwrap().ip();
        assert!(bound.is_loopback() && !bound.is_unspecified());

        // Compared only: binding a wildcard here would raise the prompt.
        for (target, local) in [
            ("127.0.0.2:5000", "127.0.0.1:0"),
            ("[::1]:5000", "[::1]:0"),
            ("192.0.2.1:5000", "0.0.0.0:0"),
            ("[2001:db8::1]:5000", "[::]:0"),
        ] {
            let local: SocketAddr = local.parse().unwrap();
            assert_eq!(local_bind_addr(target.parse().unwrap()), local, "{target}");
        }
    }

    #[test]
    fn submission_sequence_wraps_on_the_same_link() {
        let mut app = App::new();
        let link = app
            .world_mut()
            .spawn(MessageSender::<Submit>::default())
            .id();
        app.insert_resource(Owner {
            link: Some(link),
            seat: Some((TARGET, u32::MAX - 1)),
            ..Default::default()
        });
        for seq in [u32::MAX, 0, 1] {
            assert_eq!(submit(&mut app, RegionIntent::Gather, 1), Some(seq));
        }
    }

    #[test]
    fn a_new_link_waits_for_its_seat_and_resends_only_to_the_same_target() {
        let mut app = App::new();
        let link = app
            .world_mut()
            .spawn(MessageSender::<Submit>::default())
            .id();
        let intent = RegionIntent::Gather;
        let ticks = 1;
        let last = Some((
            TARGET,
            3,
            Submit {
                seq: 5,
                intent,
                ticks,
            },
        ));
        let state = paused_owner().state.unwrap();
        let mut rejoin_at = |generation, seat: Option<(RetryTarget, u32)>| {
            app.insert_resource(Owner {
                link: Some(link),
                last,
                seat,
                state: seat.map(|_| OwnerState {
                    world_generation: generation,
                    ..state.clone()
                }),
                ..Default::default()
            });
            [resend(&mut app), submit(&mut app, intent, ticks)]
        };
        // Checkpoints since the submission are expected. An older world is not.
        assert_eq!(rejoin_at(9, Some((TARGET, 5))), [Some(5), Some(6)]);
        assert_eq!(rejoin_at(2, Some((TARGET, 5))), [None, Some(6)]);
        let mut rejoin = |seat| rejoin_at(3, seat);
        assert_eq!(rejoin(None), [None, None]);
        // The server had started it, or never saw it. Either way six is next.
        assert_eq!(rejoin(Some((TARGET, 5))), [Some(5), Some(6)]);
        assert_eq!(rejoin(Some((TARGET, 4))), [Some(5), Some(6)]);
        for other in [
            RetryTarget { slot: 1, ..TARGET },
            RetryTarget {
                actor: PeerId::Netcode(2),
                ..TARGET
            },
            RetryTarget {
                seed: Some(9),
                ..TARGET
            },
            RetryTarget {
                world_id: WorldInstanceId::from_bytes([2; 16]),
                ..TARGET
            },
            RetryTarget {
                seed: None,
                ..TARGET
            },
        ] {
            assert_eq!(rejoin(Some((other, 2))), [None, Some(3)]);
        }
    }

    fn paused_owner() -> Owner {
        let atlas = elnath_sim::Atlas::new(8, 1, elnath_worldgen::generate).unwrap();
        let state = OwnerState {
            slot: 0,
            body: atlas.region([0, 0]).unwrap().actor_body(0).unwrap(),
            seq: 0,
            remaining: 0,
            region: Some(RegionId {
                seed: 8,
                x: 0,
                z: 0,
            }),
            inventory: Default::default(),
            expedition: None,
            skills: Default::default(),
            disciplines: Default::default(),
            boosts: Default::default(),
            commissions: vec![],
            material: ItemKind::Clay,
            work_ticks: [60, 120],
            met: vec![],
            task: None,
            rejected: None,
            mastery: Default::default(),
            board: Default::default(),
            world_id: Default::default(),
            world_generation: 0,
            plot_sites: vec![],
            help: None,
        };
        Owner {
            state: Some(state),
            ..Default::default()
        }
    }

    fn ledger(ack: OwnerTickAck) -> OwnerLedgerDelta {
        OwnerLedgerDelta {
            dirty: ledger_dirty::MET,
            ack,
            met: Some(vec![3]),
            region: None,
            inventory: None,
            expedition: None,
            skills: None,
            disciplines: None,
            boosts: None,
            commissions: None,
            material: None,
            work_ticks: None,
            task: None,
            rejected: None,
            mastery: None,
            board: None,
            plot_sites: None,
            help: None,
        }
    }

    #[test]
    fn same_tick_ledger_and_movement_converge_in_either_order() {
        for (before, after) in [((3, 0), (4, 9)), ((u32::MAX, 0), (0, 9)), ((4, 9), (4, 8))] {
            for ledger_first in [false, true] {
                let mut owner = paused_owner();
                let mut body = owner.state.as_ref().unwrap().body;
                let old = OwnerTickAck::new(12, before.0, before.1, body, None, None, 0);
                body.position.0[0] += 10;
                let new = OwnerTickAck::new(12, after.0, after.1, body, None, None, 0);
                if ledger_first {
                    owner.apply_ledger_delta(ledger(old));
                    owner.apply_tick_ack(new);
                } else {
                    owner.apply_tick_ack(new);
                    owner.apply_ledger_delta(ledger(old));
                }
                let state = owner.state.unwrap();
                assert_eq!(state.met, [3]);
                assert_eq!((state.seq, state.remaining), after);
                assert_eq!(state.body, body);
                assert_eq!(owner.last_ack, Some(new));
            }
        }
    }

    #[test]
    fn movement_and_crossing_converge_in_either_order() {
        for crossing_first in [false, true] {
            let mut owner = paused_owner();
            owner.region_epoch = 7;
            let original = owner.state.as_ref().unwrap().body;
            let mut body = original;
            body.position.0[0] = 50;
            let crossing = OwnerTickAck::new(65535, u32::MAX, 0, body, None, None, 0);
            let mut delta = ledger(crossing);
            delta.dirty |= ledger_dirty::REGION;
            let region = Some(RegionId {
                seed: 8,
                x: 1,
                z: 0,
            });
            delta.region = Some(region);
            delta.plot_sites = Some(vec![]);
            body.position.0[0] += 75;
            let newest = OwnerTickAck::new(0, 0, 7, body, None, None, 0);
            let movements = [
                OwnerTickAck::new(65535, 0, 9, crossing.body, None, None, 0),
                newest,
                OwnerTickAck::new(0, 0, 8, crossing.body, None, None, 0),
                crossing,
                OwnerTickAck::new(1, 1, 0, original, None, None, 7),
            ];
            if crossing_first {
                owner.apply_ledger_delta(delta.clone());
            }
            for ack in movements {
                owner.apply_tick_ack(ack);
            }
            if !crossing_first {
                assert_eq!(owner.state.as_ref().unwrap().body, original);
                owner.apply_ledger_delta(delta);
            }
            let state = owner.state.unwrap();
            assert_eq!(state.region, region);
            assert_eq!(state.met, [3]);
            assert_eq!((state.seq, state.remaining, state.body), (0, 7, body));
            let mut skills = elnath_core::Skills::default();
            skills.travel(75);
            assert_eq!(state.skills, skills);
            assert_eq!(owner.last_ack, Some(newest));
            assert_eq!(owner.pending_ack, None);
        }
    }

    #[test]
    fn only_ordered_messages_settle_a_submission() {
        let mut owner = paused_owner();
        let body = owner.state.as_ref().unwrap().body;
        let ack = |tick, seq, left| OwnerTickAck::new(tick, seq, left, body, None, None, 0);
        // An unreliable acknowledgement can be ahead of the pack.
        owner.apply_tick_ack(ack(9, 0, 0));
        assert_eq!(owner.state.as_ref().unwrap().seq, 0);
        assert_eq!(owner.settled, None);
        // An older ledger change arrives late. Numbers wrap.
        owner.apply_ledger_delta(ledger(ack(7, u32::MAX, 0)));
        assert_eq!(owner.state.as_ref().unwrap().seq, 0);
        assert_eq!(owner.settled, Some(u32::MAX));
        // One that still runs settles only those before it.
        owner.apply_ledger_delta(ledger(ack(10, 1, 5)));
        assert_eq!(owner.settled, Some(0));
        owner.apply_ledger_delta(ledger(ack(15, 1, 0)));
        assert_eq!(owner.settled, Some(1));
        // Another inbox, read late, takes nothing back.
        owner.settle(0, 0);
        assert_eq!(owner.settled, Some(1));
        owner.unseat();
        assert_eq!(owner.settled, None);
    }

    #[test]
    fn pending_movement_is_scoped_to_the_next_epoch_and_link() {
        let mut owner = paused_owner();
        let body = owner.state.as_ref().unwrap().body;
        let ack = |epoch| OwnerTickAck::new(12, 5, 0, body, None, None, epoch);
        owner.apply_tick_ack(ack(2));
        owner.apply_tick_ack(ack(7));
        assert_eq!(owner.pending_ack, None);
        owner.apply_tick_ack(ack(1));
        assert_eq!(owner.pending_ack, Some(ack(1)));
        owner.unseat();
        assert_eq!(owner.pending_ack, None);
    }

    #[test]
    fn same_tick_ledger_can_advance_a_hold_and_establish_a_new_region() {
        let mut owner = paused_owner();
        let mut body = owner.state.as_ref().unwrap().body;
        let old = OwnerTickAck::new(12, 4, 9, body, None, None, 0);
        owner.apply_tick_ack(old);
        let progress = OwnerTickAck::new(12, 4, 8, body, None, None, 0);
        owner.apply_ledger_delta(ledger(progress));
        assert_eq!(owner.last_ack, Some(progress));
        let skills = owner.state.as_ref().unwrap().skills;
        body.position.0[0] += 100;
        let crossed = OwnerTickAck::new(12, 4, 8, body, None, None, 1);
        let mut delta = ledger(crossed);
        delta.dirty |= ledger_dirty::REGION;
        let region = Some(RegionId {
            seed: 8,
            x: 1,
            z: 0,
        });
        delta.region = Some(region);
        delta.plot_sites = Some(vec![]);
        owner.apply_ledger_delta(delta);
        owner.apply_tick_ack(OwnerTickAck::new(12, 5, 0, old.body, None, None, 0));
        let state = owner.state.as_ref().unwrap();
        assert_eq!(
            (state.region, state.body, state.skills),
            (region, body, skills)
        );
        assert_eq!(owner.last_ack, Some(crossed));
        let next = OwnerTickAck::new(12, 5, 0, body, None, None, 1);
        owner.apply_tick_ack(next);
        assert_eq!(owner.last_ack, Some(next));
    }

    #[test]
    fn duplicate_stale_and_invalid_crossing_deltas_are_rejected_without_mutation() {
        let mut owner = paused_owner();
        let start_body = owner.state.as_ref().unwrap().body;
        let east = RegionId {
            seed: 8,
            x: 1,
            z: 0,
        };
        let mut east_body = start_body;
        east_body.position.0[0] = 400;
        let cross_ack = OwnerTickAck::new(20, 4, 3, east_body, None, None, 1);
        let mut valid_cross = ledger(cross_ack);
        valid_cross.dirty |= ledger_dirty::REGION;
        valid_cross.region = Some(Some(east));
        valid_cross.plot_sites = Some(vec![]);
        owner.apply_ledger_delta(valid_cross.clone());
        assert_eq!(owner.region_epoch, 1);
        assert_eq!(owner.state.as_ref().unwrap().region, Some(east));
        assert_eq!(owner.last_ack, Some(cross_ack));
        assert_eq!(owner.settled, Some(3));

        // Advance one tick in the new region so a replayed crossing would rewind if accepted.
        let mut after_body = east_body;
        after_body.position.0[0] = 475;
        let after_ack = OwnerTickAck::new(21, 5, 0, after_body, None, None, 1);
        owner.apply_tick_ack(after_ack);
        let snapshot_state = owner.state.clone();

        // 1. Duplicate/replayed crossing delta at the already-applied epoch (1) is ignored.
        owner.apply_ledger_delta(valid_cross);
        assert_eq!(owner.region_epoch, 1);
        assert_eq!(owner.last_ack, Some(after_ack));
        assert_eq!(owner.settled, Some(3));
        assert_eq!(owner.state, snapshot_state);

        // 2. Stale non-crossing delta from epoch 0 cannot corrupt current-region ledger fields.
        let mut stale_ledger = ledger(OwnerTickAck::new(22, 6, 0, start_body, None, None, 0));
        stale_ledger.met = Some(vec![9]);
        owner.apply_ledger_delta(stale_ledger);
        assert_eq!(owner.state, snapshot_state);
        assert_eq!(owner.settled, Some(3));

        // 3. Invalid crossing deltas at the next epoch (2): missing region, None region,
        //    mismatched seed, self-region, and jumped epoch (3) are all rejected.
        let bad_cases = [
            (2, None),
            (2, Some(None)),
            (
                2,
                Some(Some(RegionId {
                    seed: 99,
                    x: 2,
                    z: 0,
                })),
            ),
            (2, Some(Some(east))),
            (
                3,
                Some(Some(RegionId {
                    seed: 8,
                    x: 2,
                    z: 0,
                })),
            ),
        ];
        for (epoch, region) in bad_cases {
            let mut bad = ledger(OwnerTickAck::new(25, 7, 0, start_body, None, None, epoch));
            bad.dirty |= ledger_dirty::REGION;
            bad.region = region;
            bad.plot_sites = Some(vec![]);
            bad.met = Some(vec![7]);
            owner.apply_ledger_delta(bad);
            assert_eq!(owner.region_epoch, 1);
            assert_eq!(owner.last_ack, Some(after_ack));
            assert_eq!(owner.settled, Some(3));
            assert_eq!(owner.state, snapshot_state);
        }
    }

    #[test]
    fn a_crossing_replaces_the_plot_sites_or_is_rejected_whole() {
        let site = |x| PlotSiteView {
            xz_mm: [x, 0],
            flow: 1,
        };
        let mut owner = paused_owner();
        owner.state.as_mut().unwrap().plot_sites = vec![site(1)];
        let before = owner.state.clone();
        let east = RegionId {
            seed: 8,
            x: 1,
            z: 0,
        };
        let body = before.as_ref().unwrap().body;
        let mut delta = ledger(OwnerTickAck::new(20, 4, 0, body, None, None, 1));
        delta.dirty |= ledger_dirty::REGION;
        delta.region = Some(Some(east));
        owner.apply_ledger_delta(delta.clone());
        assert_eq!(owner.state, before);
        assert_eq!((owner.region_epoch, owner.last_ack), (0, None));
        assert_eq!(owner.settled, None);

        // Sites without their region are no better.
        let mut orphan = delta.clone();
        orphan.region = None;
        orphan.plot_sites = Some(vec![site(2)]);
        owner.apply_ledger_delta(orphan);
        assert_eq!(owner.state, before);
        assert_eq!(owner.region_epoch, 0);

        delta.plot_sites = Some(vec![site(2)]);
        owner.apply_ledger_delta(delta);
        let state = owner.state.unwrap();
        assert_eq!(
            (state.region, state.plot_sites),
            (Some(east), vec![site(2)])
        );
        assert_eq!(owner.region_epoch, 1);
    }

    #[test]
    fn replayed_crossing_after_eight_crossings_epoch_wrap_is_rejected() {
        let mut owner = paused_owner();
        let base_body = owner.state.as_ref().unwrap().body;

        let make_cross = |step: u32, x: i32| {
            let mut body = base_body;
            body.position.0[0] = 400 + (step as i32) * 10;
            let epoch = (step as u8) & 0x07;
            let ack = OwnerTickAck::new(step * 20, step, 0, body, None, None, epoch);
            let mut delta = ledger(ack);
            delta.dirty |= ledger_dirty::REGION;
            delta.region = Some(Some(RegionId { seed: 8, x, z: 0 }));
            delta.plot_sites = Some(vec![]);
            delta
        };

        // Crossing #1 lands in region x=1 at epoch 1, tick 20, seq 1.
        let first_crossing = make_cross(1, 1);
        owner.apply_ledger_delta(first_crossing.clone());
        assert_eq!(owner.region_epoch, 1);

        // Cross 7 more times (total 8 crossings), wrapping region_epoch back to 0.
        for step in 2..=8 {
            owner.apply_ledger_delta(make_cross(step, step as i32));
        }
        assert_eq!(owner.region_epoch, 0);
        assert_eq!(
            owner.state.as_ref().unwrap().region,
            Some(RegionId {
                seed: 8,
                x: 8,
                z: 0
            })
        );
        let state_after_eight = owner.state.clone();
        let ack_after_eight = owner.last_ack;
        let settled_after_eight = owner.settled;

        // Replaying crossing #1 now matches `(region_epoch + 1) & 0x07 == 1` and seed,
        // but must still be rejected by the monotonic crossing freshness check.
        owner.apply_ledger_delta(first_crossing);
        assert_eq!(owner.region_epoch, 0);
        assert_eq!(owner.state, state_after_eight);
        assert_eq!(owner.last_ack, ack_after_eight);
        assert_eq!(owner.settled, settled_after_eight);

        // A genuine 9th crossing (epoch 1, tick 180, seq 9) still succeeds cleanly.
        owner.apply_ledger_delta(make_cross(9, 9));
        assert_eq!(owner.region_epoch, 1);
        assert_eq!(
            owner.state.as_ref().unwrap().region,
            Some(RegionId {
                seed: 8,
                x: 9,
                z: 0
            })
        );
    }

    #[test]
    fn genuine_crossing_after_long_keepalive_dwell_past_half_range_is_accepted() {
        let mut owner = paused_owner();
        let mut body = owner.state.as_ref().unwrap().body;
        let east = RegionId {
            seed: 8,
            x: 1,
            z: 0,
        };
        let far_east = RegionId {
            seed: 8,
            x: 2,
            z: 0,
        };

        // Initial crossing at tick 20 establishes epoch 1.
        body.position.0[0] = 400;
        let first_ack = OwnerTickAck::new(20, 1, 0, body, None, None, 1);
        let mut first_cross = ledger(first_ack);
        first_cross.dirty |= ledger_dirty::REGION;
        first_cross.region = Some(Some(east));
        first_cross.plot_sites = Some(vec![]);
        owner.apply_ledger_delta(first_cross);
        assert_eq!(owner.region_epoch, 1);

        // Dwell 40,000 ticks (> 32,767 16-bit half-range) with Ordered keepalives
        // every 16,384 ticks refreshing `last_ordered_ack`.
        owner.apply_ordered_tick_ack(OwnerTickAck::new(20 + 16_384, 1, 0, body, None, None, 1));
        owner.apply_ordered_tick_ack(OwnerTickAck::new(20 + 32_768, 1, 0, body, None, None, 1));

        // Genuine crossing at tick 40,020 (40,000 ticks after crossing #1) must succeed.
        body.position.0[0] = 450;
        let second_ack = OwnerTickAck::new(40_020, 2, 0, body, None, None, 2);
        let mut second_cross = ledger(second_ack);
        second_cross.dirty |= ledger_dirty::REGION;
        second_cross.region = Some(Some(far_east));
        second_cross.plot_sites = Some(vec![]);
        owner.apply_ledger_delta(second_cross);
        assert_eq!(owner.region_epoch, 2);
        assert_eq!(owner.state.as_ref().unwrap().region, Some(far_east));
        assert_eq!(owner.last_ack, Some(second_ack));
    }
}
