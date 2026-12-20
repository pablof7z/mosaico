use crate::console_style::NameColors;
use crate::fabric::nip29::view::Nip29View;
use crate::who_snapshot::OtherRootSummary;
use owo_colors::OwoColorize as _;
use std::fmt::Write as _;

pub(super) fn append_other_roots(
    view: &Nip29View,
    out: &mut String,
    other_roots: &[OtherRootSummary],
    colors: NameColors,
) {
    let color = colors.enabled();
    if other_roots.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "{}",
        style("Other workspaces", color, HumanStyle::Header)
    );
    for root in other_roots {
        let name = if color {
            colors.paint(
                &root.root,
                &crate::workspace::name_for_root(view.groups(), &root.root),
                true,
            )
        } else {
            root.root.clone()
        };
        let agents = root
            .agents
            .iter()
            .map(|agent| style(&format!("@{agent}"), color, HumanStyle::Agent))
            .collect::<Vec<_>>()
            .join(", ");
        let count = format!(
            "{} agent{}",
            root.agent_count,
            if root.agent_count == 1 { "" } else { "s" }
        );
        let about = root
            .about
            .as_deref()
            .filter(|about| !about.trim().is_empty())
            .map(|about| format!(" - {about}"))
            .unwrap_or_default();
        if agents.is_empty() {
            let _ = writeln!(out, "  {}  {}{}", name, dim(&count, color), about);
        } else {
            let _ = writeln!(
                out,
                "  {}  {}  {}{}",
                name,
                dim(&count, color),
                agents,
                about
            );
        }
    }
    out.push('\n');
}

#[derive(Clone, Copy)]
enum HumanStyle {
    Agent,
    Header,
}

fn style(text: &str, color: bool, style: HumanStyle) -> String {
    if !color {
        return text.to_string();
    }
    match style {
        HumanStyle::Agent => text.cyan().to_string(),
        HumanStyle::Header => text.bold().to_string(),
    }
}

fn dim(text: &str, color: bool) -> String {
    if color {
        text.dimmed().to_string()
    } else {
        text.to_string()
    }
}
