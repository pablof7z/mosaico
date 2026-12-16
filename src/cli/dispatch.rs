use anyhow::{Context, Result};
use clap::Args;
use std::path::PathBuf;

#[derive(Args)]
pub(in crate::cli) struct DispatchArgs {
    /// Agent/backend target as slug[@backend].
    #[arg(index = 1)]
    target: String,
    /// Target workspace/root channel where the new session runs.
    #[arg(long)]
    workspace: String,
    /// Fully-qualified channel to join (e.g. `'#workspace/child'`). Quote in
    /// the shell so `#…` is not a comment. Repeat to join several channels.
    #[arg(long = "channel", value_parser = super::admin::parse_channel_path)]
    channels: Vec<String>,
    /// Message to send after the new session ACKs. Literal `\n` sequences
    /// become line breaks. Use "-" to read stdin verbatim.
    #[arg(long)]
    message: Option<String>,
    /// Signing key (bech32 nsec or hex secret key) for standalone callers
    /// outside a Mosaico agent session (or set MOSAICO_NSEC).
    #[arg(long, value_name = "NSEC", conflicts_with = "nsec_file")]
    nsec: Option<String>,
    /// Path to a file containing a bech32 nsec or hex secret key for
    /// standalone callers outside a Mosaico agent session.
    #[arg(long, value_name = "PATH", conflicts_with = "nsec")]
    nsec_file: Option<PathBuf>,
    /// Print JSON with dispatch/message event IDs, handle, pubkey, and channel.
    #[arg(long)]
    json: bool,
}

fn resolve_standalone_nsec(
    nsec: Option<String>,
    nsec_file: Option<PathBuf>,
) -> Result<Option<String>> {
    resolve_standalone_nsec_from(nsec, nsec_file, std::env::var("MOSAICO_NSEC").ok())
}

fn resolve_standalone_nsec_from(
    nsec: Option<String>,
    nsec_file: Option<PathBuf>,
    env_nsec: Option<String>,
) -> Result<Option<String>> {
    let raw = match (nsec, nsec_file, env_nsec) {
        (Some(_), Some(_), _) => anyhow::bail!("cannot combine --nsec with --nsec-file"),
        (Some(_), None, Some(_)) => anyhow::bail!("cannot combine --nsec with MOSAICO_NSEC"),
        (None, Some(_), Some(_)) => {
            anyhow::bail!("cannot combine --nsec-file with MOSAICO_NSEC")
        }
        (Some(secret), None, None) => secret,
        (None, Some(path), None) => std::fs::read_to_string(&path)
            .with_context(|| format!("reading --nsec-file {}", path.display()))?,
        (None, None, Some(secret)) => secret,
        (None, None, None) => return Ok(None),
    };
    let trimmed = raw.trim();
    nostr::key::Keys::parse(trimmed)
        .map_err(|_| anyhow::anyhow!("invalid --nsec; expected a bech32 nsec or hex secret key"))?;
    Ok(Some(trimmed.to_string()))
}

pub(in crate::cli) async fn dispatch(args: DispatchArgs) -> Result<()> {
    let standalone_nsec = resolve_standalone_nsec(args.nsec, args.nsec_file)?;
    let message = super::messaging::resolve_send_message_body(args.message)?;
    let params = match standalone_nsec {
        Some(nsec) => serde_json::json!({
            "target": args.target,
            "workspace": args.workspace,
            "channels": args.channels,
            "message": message,
            "nsec": nsec,
        }),
        None => crate::cli::rpc_params(serde_json::json!({
            "target": args.target,
            "workspace": args.workspace,
            "channels": args.channels,
            "message": message,
        })),
    };
    let v = super::daemon_call_async("dispatch", params).await?;
    if args.json {
        println!("{v}");
    } else {
        println!("{}", crate::channel_render::format_dispatch_result(&v));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::resolve_standalone_nsec_from;
    use clap::{error::ErrorKind, Parser};

    #[test]
    fn dispatch_parses_repeated_channels() {
        let cli = crate::cli::args::Cli::try_parse_from([
            "mosaico",
            "dispatch",
            "codex@backend2",
            "--workspace",
            "project2",
            "--channel",
            "#project2/qa",
            "--channel",
            "#project1/bug-123",
            "--message",
            "investigate",
        ])
        .unwrap();

        match cli.cmd.expect("expected dispatch command") {
            crate::cli::args::Cmd::Dispatch(args) => {
                assert_eq!(args.target, "codex@backend2");
                assert_eq!(args.workspace, "project2");
                assert_eq!(args.channels, vec!["#project2/qa", "#project1/bug-123"]);
                assert_eq!(args.message.as_deref(), Some("investigate"));
                assert!(args.nsec.is_none());
                assert!(args.nsec_file.is_none());
                assert!(!args.json);
            }
            _ => panic!("expected dispatch command"),
        }
    }

    #[test]
    fn dispatch_parses_nsec_and_json() {
        let cli = crate::cli::args::Cli::try_parse_from([
            "mosaico",
            "dispatch",
            "agy",
            "--workspace",
            "household",
            "--nsec",
            "example-key",
            "--json",
            "--message",
            "claim note",
        ])
        .unwrap();

        match cli.cmd.expect("expected dispatch command") {
            crate::cli::args::Cmd::Dispatch(args) => {
                assert_eq!(args.nsec.as_deref(), Some("example-key"));
                assert!(args.nsec_file.is_none());
                assert!(args.json);
            }
            _ => panic!("expected dispatch command"),
        }
    }

    #[test]
    fn dispatch_parses_nsec_file_and_rejects_conflict_with_nsec() {
        let cli = crate::cli::args::Cli::try_parse_from([
            "mosaico",
            "dispatch",
            "agy",
            "--workspace",
            "household",
            "--nsec-file",
            "/tmp/hook.nsec",
            "--message",
            "claim note",
        ])
        .unwrap();

        match cli.cmd.expect("expected dispatch command") {
            crate::cli::args::Cmd::Dispatch(args) => {
                assert!(args.nsec.is_none());
                assert_eq!(
                    args.nsec_file.as_deref(),
                    Some(std::path::Path::new("/tmp/hook.nsec"))
                );
            }
            _ => panic!("expected dispatch command"),
        }

        let err = crate::cli::args::Cli::try_parse_from([
            "mosaico",
            "dispatch",
            "agy",
            "--workspace",
            "household",
            "--nsec",
            "inline-key",
            "--nsec-file",
            "/tmp/hook.nsec",
            "--message",
            "claim note",
        ])
        .err()
        .expect("conflicting nsec flags must fail");
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
    }

    #[test]
    fn resolve_standalone_nsec_trims_file_env_and_redacts_invalid_keys() {
        let dir = tempfile::tempdir().unwrap();
        let valid_hex = nostr::key::Keys::generate().secret_key().to_secret_hex();
        let valid_path = dir.path().join("valid.nsec");
        std::fs::write(&valid_path, format!("  {valid_hex}\n")).unwrap();
        assert_eq!(
            resolve_standalone_nsec_from(None, Some(valid_path.clone()), None).unwrap(),
            Some(valid_hex.clone())
        );
        assert_eq!(
            resolve_standalone_nsec_from(None, None, Some(format!("{valid_hex}\n"))).unwrap(),
            Some(valid_hex.clone())
        );

        let conflict_err =
            resolve_standalone_nsec_from(None, Some(valid_path), Some(valid_hex.clone()))
                .unwrap_err()
                .to_string();
        assert!(conflict_err.contains("cannot combine --nsec-file with MOSAICO_NSEC"));
        assert!(!conflict_err.contains(&valid_hex));

        let bad_secret = "not-a-valid-secret-placeholder";
        let err = resolve_standalone_nsec_from(Some(bad_secret.into()), None, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid --nsec"));
        assert!(!err.contains(bad_secret));

        let bad_path = dir.path().join("bad.nsec");
        std::fs::write(&bad_path, format!("{bad_secret}\n")).unwrap();
        let err = resolve_standalone_nsec_from(None, Some(bad_path), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid --nsec"));
        assert!(!err.contains(bad_secret));

        let empty_env_err = resolve_standalone_nsec_from(None, None, Some(String::new()))
            .unwrap_err()
            .to_string();
        assert!(empty_env_err.contains("invalid --nsec"));
    }
}
