//! A client holds no simulation. It submits intents and reads what the server
//! replicates to it.
use crate::{
    Ordered, OwnerLedgerDelta, OwnerState, OwnerTickAck, Pose, Submit, TICK, Who, ZoneServer,
    ZoneStamp, newer, newer_tick, protocol,
};
use bevy_app::{App, Update};
use bevy_ecs::prelude::*;
use elnath_core::PositionMm;
use elnath_sim::RegionIntent;
use lightyear::crossbeam::CrossbeamIo;
use lightyear::prelude::client::*;
use lightyear::prelude::*;
use serde::Serialize;
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};

/// This client's connection and the latest owner-only state from the server.
#[derive(Resource, Default)]
pub struct Owner {
    pub state: Option<OwnerState>,
    /// Latest compact tick/combat acknowledgement received from the server.
    pub last_ack: Option<OwnerTickAck>,
    link: Option<Entity>,
    /// `leave` was called on `link`. What still arrives on it is ignored.
    left: bool,
    /// This link's slot and newest submission number. The server's first
    /// message sets both.
    seat: Option<(u16, u32)>,
    /// The latest submission and the slot it was for. Outlives its link.
    last: Option<(u16, Submit)>,
    /// Wrapping low-16-bit tick of the latest applied `OwnerTickAck` / `OwnerLedgerDelta`.
    /// The server's reliable `OWNER_KEEPALIVE_TICKS` ack keeps it within the
    /// `newer_tick` half-range however long the owner stays idle.
    last_tick: Option<u16>,
    /// 3-bit region crossing epoch matching the server's `Seat::region_epoch`.
    region_epoch: u8,
}

impl Owner {
    /// Forget the seat of a link that ended. The link stays, so its disconnect
    /// packets are still sent, and `last` stays for `resend` on the next one.
    fn unseat(&mut self) {
        (
            self.state,
            self.seat,
            self.last_ack,
            self.last_tick,
            self.region_epoch,
        ) = (None, None, None, None, 0);
    }

    pub(crate) fn apply_ledger_delta(&mut self, delta: OwnerLedgerDelta) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let region_changed = (delta.dirty & crate::ledger_dirty::REGION) != 0;
        let skills_changed = (delta.dirty & crate::ledger_dirty::SKILLS) != 0;
        let tick = delta.ack.tick();
        delta.apply_ledger(state);
        self.region_epoch = delta.ack.region_epoch();
        if region_changed
            || self
                .last_tick
                .is_none_or(|prev| prev == tick || newer_tick(tick, prev))
        {
            if region_changed || skills_changed {
                delta.ack.apply_without_stride(state);
            } else {
                delta.ack.apply(state);
            }
            self.last_tick = Some(tick);
            self.last_ack = Some(delta.ack);
        }
    }

    pub(crate) fn apply_tick_ack(&mut self, ack: OwnerTickAck) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        if ack.region_epoch() != self.region_epoch {
            return;
        }
        let tick = ack.tick();
        if let Some(prev) = self.last_tick
            && !newer_tick(tick, prev)
        {
            // While the server is paused, `ack.tick() == prev` may still carry a
            // newer submission sequence or hold countdown.
            let same_tick_progress = tick == prev
                && (newer(ack.seq(), state.seq)
                    || (ack.seq() == state.seq && ack.remaining() < state.remaining));
            if !same_tick_progress {
                return;
            }
        }
        ack.apply(state);
        self.last_tick = Some(tick);
        self.last_ack = Some(ack);
    }
}

type OwnerInboxes<'w> = (
    Option<&'w mut MessageReceiver<OwnerState>>,
    Option<&'w mut MessageReceiver<OwnerLedgerDelta>>,
    Option<&'w mut MessageReceiver<OwnerTickAck>>,
);

fn receive(
    mut owner: ResMut<Owner>,
    mut inboxes: Query<OwnerInboxes<'_>>,
    ended: Query<(), With<Disconnected>>,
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
    let Ok((full_inbox, delta_inbox, ack_inbox)) = inboxes.get_mut(link) else {
        return;
    };
    if let Some(mut full_inbox) = full_inbox
        && let Some(state) = full_inbox.receive().last()
    {
        owner.seat.get_or_insert((state.slot, state.seq));
        owner.state = Some(state);
        owner.last_ack = None;
        owner.last_tick = None;
        owner.region_epoch = 0;
    }
    if let Some(mut delta_inbox) = delta_inbox {
        for delta in delta_inbox.receive() {
            owner.apply_ledger_delta(delta);
        }
    }
    if let Some(mut ack_inbox) = ack_inbox {
        for ack in ack_inbox.receive() {
            owner.apply_tick_ack(ack);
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

fn connect(client: &mut App, auth: Authentication, io: impl Bundle) -> Result<(), String> {
    let netcode = NetcodeClient::new(auth, NetcodeConfig::default())
        .map_err(|error| format!("Connect token refused: {error}"))?;
    let world = client.world_mut();
    if let Some(old) = world.resource_mut::<Owner>().link.take() {
        world.despawn(old);
    }
    let link = world.spawn((netcode, ReplicationReceiver, io)).id();
    world.trigger(Connect { entity: link });
    let mut owner = world.resource_mut::<Owner>();
    *owner = Owner {
        link: Some(link),
        last: owner.last,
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
    connect(client, auth, ours)
}

/// Connect over UDP to the server address inside the token.
pub fn join_udp(client: &mut App, auth: Authentication) -> Result<(), String> {
    let any = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0);
    connect(client, auth, (UdpIo::default(), LocalAddr(any)))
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
/// before the server's first message, without a submission, or on another slot.
///
/// This holds across a restart of a server that saves its zone. One that
/// crashed goes back to its last checkpoint, and runs the submission again only
/// if that checkpoint does not contain it.
pub fn resend(client: &mut App) -> Option<u32> {
    let owner = client.world().resource::<Owner>();
    let ((slot, _), (sent_to, submit)) = (owner.seat?, owner.last?);
    if slot != sent_to {
        return None;
    }
    send(client, submit)
}

fn send(client: &mut App, submit: Submit) -> Option<u32> {
    let world = client.world_mut();
    let owner = world.resource::<Owner>();
    let (link, (slot, newest)) = (owner.link?, owner.seat?);
    // The link can end before `receive` has seen it.
    if world.get::<Disconnected>(link).is_some() {
        return None;
    }
    world
        .get_mut::<MessageSender<Submit>>(link)?
        .send::<Ordered>(submit);
    let mut owner = world.resource_mut::<Owner>();
    if newer(submit.seq, newest) {
        owner.seat = Some((slot, submit.seq));
    }
    owner.last = Some((slot, submit));
    Some(submit.seq)
}

/// Everything this client currently knows about the zone. Empty without a link.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ZoneView {
    pub stamp: Option<ZoneStamp>,
    /// Bodies inside this client's area of interest.
    pub poses: BTreeMap<Who, PositionMm>,
    pub owner: Option<OwnerState>,
}

#[derive(Serialize)]
struct Shared<'a>(&'a Option<ZoneStamp>, Vec<(&'a Who, &'a PositionMm)>);

impl ZoneView {
    pub fn read(client: &mut App) -> Self {
        let world = client.world_mut();
        let owner = world.resource::<Owner>();
        let live = |link| !owner.left && world.get::<Disconnected>(link).is_none();
        if !owner.link.is_some_and(live) {
            return Self::default();
        }
        let mut stamps = world.query_filtered::<&ZoneStamp, With<Remote>>();
        let mut bodies = world.query_filtered::<(&Who, &Pose), With<Remote>>();
        // The ordered owner channel and replicated components can arrive
        // separately. Never interpret another region's local pose here.
        let owner = world.resource::<Owner>().state.clone();
        let region = owner.as_ref().and_then(|o| o.region).map(|id| [id.x, id.z]);
        Self {
            stamp: stamps.iter(world).next().cloned(),
            poses: bodies
                .iter(world)
                .filter(|(_, pose)| Some(pose.1) == region)
                .map(|(who, pose)| (*who, pose.0))
                .collect(),
            owner,
        }
    }
    /// This client's own body, once the server has seated and replicated it.
    pub fn me(&self) -> Option<PositionMm> {
        let slot = self.owner.as_ref()?.slot;
        self.poses.get(&Who::Actor(slot)).copied()
    }
    /// BLAKE3 of the stamp and the visible poses. Owner state is left out, so
    /// two clients with the same area of interest agree.
    pub fn digest(&self) -> serde_json::Result<String> {
        elnath_core::digest(&Shared(&self.stamp, self.poses.iter().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_sequence_wraps_on_the_same_link() {
        let mut app = App::new();
        let link = app
            .world_mut()
            .spawn(MessageSender::<Submit>::default())
            .id();
        app.insert_resource(Owner {
            link: Some(link),
            seat: Some((0, u32::MAX - 1)),
            ..Default::default()
        });
        for seq in [u32::MAX, 0, 1] {
            assert_eq!(submit(&mut app, RegionIntent::Gather, 1), Some(seq));
        }
    }

    #[test]
    fn a_new_link_waits_for_its_seat_and_resends_only_to_the_same_slot() {
        let mut app = App::new();
        let link = app
            .world_mut()
            .spawn(MessageSender::<Submit>::default())
            .id();
        let intent = RegionIntent::Gather;
        let ticks = 1;
        let last = Some((
            0,
            Submit {
                seq: 5,
                intent,
                ticks,
            },
        ));
        let mut rejoin = |seat| {
            app.insert_resource(Owner {
                link: Some(link),
                last,
                seat,
                ..Default::default()
            });
            [resend(&mut app), submit(&mut app, intent, ticks)]
        };
        assert_eq!(rejoin(None), [None, None]);
        // The server had started it, or never saw it. Either way six is next.
        assert_eq!(rejoin(Some((0, 5))), [Some(5), Some(6)]);
        assert_eq!(rejoin(Some((0, 4))), [Some(5), Some(6)]);
        assert_eq!(rejoin(Some((1, 2))), [None, Some(3)]);
    }
}
