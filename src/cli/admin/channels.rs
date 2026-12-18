use super::*;

mod list;

// ── channels (NIP-29 subgroup task rooms) ────────────────────────────────────

pub async fn channels(action: ChannelAction) -> Result<()> {
    match action {
        ChannelAction::Add(args) => return super::channel_add::channel_add(args).await,
        ChannelAction::Read {
            id,
            since,
            limit,
            offset,
            tail,
            live,
            channel,
        } => {
            crate::cli::messaging::channel_read(crate::cli::messaging::ChannelReadRequest {
                id,
                since,
                limit,
                offset,
                tail,
                live,
                channel,
            })
            .await?;
        }
        ChannelAction::Search(args) => crate::cli::search::channel_search(args).await?,
        ChannelAction::Send {
            message,
            message_flag,
            attachments,
            tags,
            force,
            channel,
            wait,
        } => {
            let message =
                crate::cli::messaging::resolve_send_message_body(message_flag.or(message))?;
            let attachments = crate::attachment::canonicalize(attachments)?;
            crate::cli::messaging::channel_send(crate::cli::messaging::ChannelSendRequest {
                message,
                attachments,
                tags,
                force,
                channel,
                wait,
            })
            .await?;
        }
        ChannelAction::Ask {
            message,
            message_flag,
            questions_json,
            id,
            title,
            short_title,
            description,
            options,
            multiple,
            freeform,
            tags,
            force,
            channel,
            wait,
        } => {
            crate::cli::messaging::channel_ask(crate::cli::messaging::ChannelAskRequest {
                message: message_flag.or(message),
                questions_json,
                id,
                title,
                short_title,
                description,
                options,
                multiple,
                freeform,
                tags,
                force,
                channel,
                wait,
            })
            .await?;
        }
        ChannelAction::Answer {
            id,
            answers,
            answers_json,
            content,
            json,
        } => {
            crate::cli::messaging::channel_answer(crate::cli::messaging::ChannelAnswerRequest {
                id,
                answers,
                answers_json,
                content,
                json,
            })
            .await?;
        }
        ChannelAction::Reply {
            id,
            message,
            message_flag,
            attachments,
        } => {
            let message =
                crate::cli::messaging::resolve_send_message_body(message_flag.or(message))?;
            let attachments = crate::attachment::canonicalize(attachments)?;
            crate::cli::messaging::channel_reply(id, message, attachments).await?;
        }
        ChannelAction::React { id, emoji } => {
            crate::cli::messaging::channel_react(id, emoji).await?;
        }
        ChannelAction::Create {
            path,
            about,
            agents,
        } => {
            return super::channel_create::channel_create(path, about, agents).await;
        }
        ChannelAction::Edit { channel, about } => {
            let v = daemon_call_async(
                "channel_edit",
                crate::cli::rpc_params(serde_json::json!({
                    "channel": channel.clone(),
                    "about": about.clone(),
                })),
            )
            .await?;
            let id = v["id"].as_str().unwrap_or("");
            let suffix = if id.is_empty() {
                String::new()
            } else {
                format!(": {id}")
            };
            println!(
                "updated channel {}{suffix}",
                v["channel"].as_str().unwrap_or(&channel)
            );
        }
        ChannelAction::Init { force } => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let (slug, path) = crate::workspace::register_workspace(&cwd, force)?;
            let response = daemon_call_async(
                "channel_init",
                crate::cli::rpc_params(serde_json::json!({
                    "channel": crate::channel_ref::format_channel_ref(&slug, &[]),
                    "path": path,
                })),
            )
            .await?;
            let workspace = response["channel"].as_str().unwrap_or(&slug);
            let workspace =
                crate::console_style::NameColors::for_stdout().paint(workspace, &slug, false);
            println!(
                "initialized channel {} at {}",
                workspace,
                response["path"].as_str().unwrap_or_default()
            );
        }
        ChannelAction::List {
            workspace,
            all,
            recursive,
        } => {
            list::run(workspace, all, recursive).await?;
        }
        ChannelAction::Join { channel } => {
            let v = daemon_call_async(
                "channel_join",
                crate::cli::rpc_params(serde_json::json!({ "channel": channel.clone() })),
            )
            .await?;
            println!(
                "joined channel {}",
                v["channel"].as_str().unwrap_or(&channel)
            );
            if let Some(notice) = v["history_notice"]
                .as_str()
                .filter(|notice| !notice.is_empty())
            {
                println!("{notice}");
            }
        }
        ChannelAction::Leave { channel } => {
            let v = daemon_call_async(
                "channel_leave",
                crate::cli::rpc_params(serde_json::json!({ "channel": channel.clone() })),
            )
            .await?;
            println!("left channel {}", v["channel"].as_str().unwrap_or(&channel));
        }
        ChannelAction::Archive { channel } => {
            let v = daemon_call_async(
                "channel_archive",
                crate::cli::rpc_params(serde_json::json!({ "channel": channel.clone() })),
            )
            .await?;
            let removed = v["removed_members"].as_u64().unwrap_or(0);
            println!(
                "archived channel {} (removed {} non-admin member(s))",
                v["channel"].as_str().unwrap_or(&channel),
                removed
            );
        }
    }
    Ok(())
}
