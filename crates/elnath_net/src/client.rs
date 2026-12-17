//! A client holds no simulation. It submits intents and reads what the server
//! replicates to it.
use crate::{Ordered, OwnerState, Pose, Submit, TICK, Who, ZoneServer, ZoneStamp, protocol};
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
    link: Option<Entity>,
    seq: u32,
}

fn receive(mut owner: ResMut<Owner>, mut inbox: Query<&mut MessageReceiver<OwnerState>>) {
    for mut inbox in &mut inbox {
        if let Some(state) = inbox.receive().last() {
            owner.state = Some(state);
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
    *world.resource_mut::<Owner>() = Owner {
        link: Some(link),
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

/// Tell the server this client is going. Its slot stays reserved for its id.
pub fn leave(client: &mut App) {
    let world = client.world_mut();
    if let Some(link) = world.resource::<Owner>().link {
        world.trigger(Disconnect { entity: link });
    }
    world.resource_mut::<Owner>().state = None;
}

/// Ask the server to apply `intent` for `ticks` ticks, replacing any earlier
/// submission. Returns the sequence number `OwnerState` will echo.
pub fn submit(client: &mut App, intent: RegionIntent, ticks: u16) -> Option<u32> {
    let world = client.world_mut();
    let link = world.resource::<Owner>().link?;
    let seq = world.resource::<Owner>().seq.wrapping_add(1);
    world
        .get_mut::<MessageSender<Submit>>(link)?
        .send::<Ordered>(Submit { seq, intent, ticks });
    world.resource_mut::<Owner>().seq = seq;
    Some(seq)
}

/// Everything this client currently knows about the zone.
#[derive(Debug, Clone, PartialEq, Eq)]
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
            seq: u32::MAX - 1,
            state: None,
        });
        for seq in [u32::MAX, 0, 1] {
            assert_eq!(submit(&mut app, RegionIntent::Gather, 1), Some(seq));
        }
    }
}
