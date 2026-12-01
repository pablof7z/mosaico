mod args;
mod data;
mod delete;
mod editor;
mod usage;

use anyhow::{Context, Result};
use owo_colors::OwoColorize as _;
use std::io::IsTerminal as _;

use args::AgentAction;
pub(in crate::cli) use args::AgentsArgs;
pub(in crate::cli) use data::{contains_ignore_case, harness_name, AgentKind, AgentRow};
pub(in crate::cli) use delete::DeleteScope;

pub(in crate::cli) async fn agents(args: AgentsArgs) -> Result<()> {
    if args.action.is_none() {
        return interactive().await;
    }
    match args.action.expect("checked above") {
        AgentAction::List => list().await,
        AgentAction::Add {
            slug,
            harness,
            profile,
            preset,
        } => add(&slug, &harness, profile.as_deref(), preset.as_deref()).await,
        AgentAction::Remove { slug } => remove(&slug).await,
    }
}

async fn interactive() -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return list().await;
    }
    crate::cli::interactive::session_picker::agents().await
}

pub(in crate::cli) async fn ordered_inventory() -> Result<Vec<AgentRow>> {
    let (loaded, usage) = tokio::try_join!(data::load(), usage::fetch(crate::util::now_secs()))?;
    let mut rows = usage::ordered_rows(loaded, &usage);
    // Native-profile-only agents (no Mosaico agent config yet) come after
    // configured and generic launch targets. The sort is stable within groups.
    rows.sort_by_key(|row| row.kind == AgentKind::NativeProfile);
    Ok(rows)
}

pub(in crate::cli) async fn edit_inventory_row(row: &AgentRow) -> Result<()> {
    editor::edit(row).await?;
    schedule_backend_profile_refresh().await;
    Ok(())
}

pub(in crate::cli) async fn delete_inventory_row(row: &AgentRow, scope: DeleteScope) -> Result<()> {
    delete::delete(row, scope).await
}

pub(in crate::cli) async fn blacklist_agents(slugs: &[String]) -> Result<()> {
    crate::cli::daemon_call_async("agent_blacklist", serde_json::json!({ "slugs": slugs })).await?;
    Ok(())
}

async fn list() -> Result<()> {
    let (loaded, usage) = tokio::try_join!(data::load(), usage::fetch(crate::util::now_secs()))?;
    let rows = usage::ordered_rows(loaded, &usage);
    if rows.is_empty() {
        println!("No configured or installed agents.");
        return Ok(());
    }
    for row in rows {
        let source = match row.kind {
            AgentKind::Configured => "configured",
            AgentKind::NativeProfile => "native profile",
            AgentKind::Generic => "generic",
        };
        println!(
            "{}  {} · {}",
            row.slug.bold(),
            row.description,
            source.dimmed()
        );
    }
    Ok(())
}

async fn add(slug: &str, harness: &str, profile: Option<&str>, preset: Option<&str>) -> Result<()> {
    let saved = save_agent_config(
        slug,
        harness,
        profile.map(str::to_string),
        preset.map(str::to_string),
        None,
        false,
    )
    .await?;
    println!(
        "{} {} · {}",
        if saved.created { "Created" } else { "Updated" },
        slug.bold(),
        saved.harness
    );
    schedule_backend_profile_refresh().await;
    Ok(())
}

async fn remove(slug: &str) -> Result<()> {
    if remove_agent_config(slug).await? {
        println!("Deleted {}", slug.bold());
        schedule_backend_profile_refresh().await;
    } else {
        eprintln!("no such configured agent: {slug}");
    }
    Ok(())
}

pub(super) struct SavedAgent {
    pub(super) created: bool,
    pub(super) harness: String,
}

pub(super) async fn save_agent_config(
    slug: &str,
    harness: &str,
    profile: Option<String>,
    preset: Option<String>,
    per_session_key: Option<bool>,
    require_native_profile: bool,
) -> Result<SavedAgent> {
    let value = crate::cli::daemon_call_async(
        "agent_save",
        serde_json::json!({
            "slug": slug,
            "harness": harness,
            "profile": profile,
            "preset": preset,
            "per_session_key": per_session_key,
            "require_native_profile": require_native_profile,
        }),
    )
    .await?;
    Ok(SavedAgent {
        created: value["created"]
            .as_bool()
            .context("agent_save response missing created")?,
        harness: value["harness"]
            .as_str()
            .context("agent_save response missing harness")?
            .to_string(),
    })
}

pub(super) async fn remove_agent_config(slug: &str) -> Result<bool> {
    let value =
        crate::cli::daemon_call_async("agent_remove", serde_json::json!({ "slug": slug })).await?;
    value["removed"]
        .as_bool()
        .context("agent_remove response missing removed")
}

pub(super) async fn schedule_backend_profile_refresh() {
    match crate::cli::daemon_call_async("backend_profile_refresh", serde_json::json!({})).await {
        Ok(_) => {}
        Err(error) => eprintln!("  backend profile refresh deferred: {error}"),
    }
}
