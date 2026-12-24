use super::{ChannelCtx, Nip29Provider};
use crate::fabric::group_management::GroupPublishOutcome;
use crate::fabric::nip29::readiness::ChannelReadinessError;
use nostr::key::Keys;

pub(super) async fn missing_group(
    provider: &Nip29Provider,
    ctx: &ChannelCtx<'_>,
    parent: Option<&str>,
    keys: &Keys,
) -> Result<bool, ChannelReadinessError> {
    let creation = if let Some(parent) = parent {
        let name = ctx
            .name
            .filter(|name| !name.is_empty())
            .unwrap_or(ctx.channel);
        provider
            .nip29_create_subgroup_outcome(ctx.channel, name, parent, keys)
            .await
    } else {
        provider.nip29_create_root_outcome(ctx.channel, keys).await
    };
    match creation {
        GroupPublishOutcome::Published => Ok(true),
        GroupPublishOutcome::Failed(error) => {
            // A concurrent creator may have won after our initial snapshot, OR
            // our own `9007 create-group` may have succeeded while `9002 lock-closed`
            // failed. Check live relay state directly: only treat the race as
            // settled when the relay reports the group exists AND is closed.
            match provider.relay_group_snapshot(ctx.channel).await {
                Ok(snapshot) => match snapshot.metadata {
                    Some(metadata) if metadata.is_closed() => Ok(false),
                    Some(_) => Err(ChannelReadinessError::from(error).context(
                        "group exists on relay after creation failure but is not locked closed",
                    )),
                    None => Err(ChannelReadinessError::from(error)
                        .context("relay metadata remained absent after group creation")),
                },
                Err(read_error) => Err(ChannelReadinessError::reason(format!("{read_error:#}"))
                    .context("group creation failed and relay metadata could not be checked")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fabric::nip29::view::Nip29ViewStore;
    use crate::nostr_runtime::tests::relay::{AckMode, TestRelay};
    use nostr::prelude::{EventBuilder, FinalizeEvent, Keys, Kind, Tag};
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn missing_group_does_not_accept_unlocked_group_after_creation_failure() {
        let relay_keys = Keys::generate();
        let backend_keys = Keys::generate();
        // Simulate a group whose 9007 succeeded (39000 exists) but 9002 lock-closed failed (no "closed" tag).
        let unlocked_meta = EventBuilder::new(Kind::Custom(39_000), "")
            .tags([
                Tag::custom("d", ["open-room"]),
                Tag::custom("name", ["open-room"]),
            ])
            .finalize(&relay_keys)
            .unwrap();
        let relay = TestRelay::new(
            AckMode::Reject("blocked: transient".into()),
            [unlocked_meta],
        );
        let runtime =
            crate::nostr_runtime::tests::runtime(&relay, Duration::from_millis(500)).await;
        let provider = Nip29Provider::new(
            runtime,
            Arc::new(Nip29ViewStore::default()),
            Arc::new(crate::state::StoreLock::new(
                crate::state::Store::open_memory().unwrap(),
            )),
            backend_keys.public_key(),
            None,
            Vec::new(),
        );
        let ctx = ChannelCtx {
            channel: "open-room",
            expect_member: None,
            parent_hint: None,
            name: None,
        };

        let result = missing_group(&provider, &ctx, None, &backend_keys).await;
        assert!(
            result.is_err(),
            "an unlocked group after creation failure must degrade rather than settle as Ready"
        );
    }
}
