//! Test seeder for `Nip29ViewStore` and `Nip29View`.

use std::sync::Arc;

use crate::domain::read_model::{Profile, RelayEvent, Status};
pub(crate) use crate::group_projection::{TestGroup, TestGroupDelivery};

use super::{Nip29View, Nip29ViewStore};

#[derive(Clone, Default)]
pub(crate) struct TestRelayDelivery {
    profiles: Vec<Profile>,
    statuses: Vec<Status>,
    events: Vec<RelayEvent>,
}

impl TestRelayDelivery {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn profiles(mut self, profiles: impl IntoIterator<Item = Profile>) -> Self {
        self.profiles = profiles.into_iter().collect();
        self
    }

    pub(crate) fn statuses(mut self, statuses: impl IntoIterator<Item = Status>) -> Self {
        self.statuses = statuses.into_iter().collect();
        self
    }

    pub(crate) fn events(mut self, events: impl IntoIterator<Item = RelayEvent>) -> Self {
        self.events = events.into_iter().collect();
        self
    }

    pub(crate) fn event_ids(&self) -> impl Iterator<Item = &str> {
        self.events.iter().map(|event| event.id.as_str())
    }
}

impl Nip29ViewStore {
    pub(crate) fn install_test_group_delivery(&self, delivery: TestGroupDelivery) {
        {
            let mut current = self
                .current
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            let next = Arc::new(Nip29View::from_parts(
                delivery.projection(),
                current.profiles().to_vec(),
                current.statuses().to_vec(),
                current.events().to_vec(),
            ));
            *current = next;
        }
        self.changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
        self.groups_changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub(crate) fn install_test_relay_delivery(&self, delivery: TestRelayDelivery) {
        {
            let mut current = self
                .current
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            let next = Arc::new(Nip29View::from_parts(
                current.groups().clone(),
                delivery.profiles,
                delivery.statuses,
                delivery.events,
            ));
            *current = next;
        }
        self.changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
}
