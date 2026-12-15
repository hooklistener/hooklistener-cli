//! `static-tunnel` commands: reserved tunnel subdomains.

use anyhow::Result;
use clap::Subcommand;
use std::ops::ControlFlow;

use crate::api::ApiClient;
use crate::commands::confirm_destructive_action;
use crate::credentials::{ensure_valid_token, require_organization};
use crate::output::Stylize;
use crate::render::{
    OutputField, OutputStatus, new_table, output_field, print_context, print_empty_state,
    print_field, print_json, print_status, print_status_block, sanitize_terminal_display,
};
use crate::{api, config};

#[derive(Subcommand)]
pub enum StaticTunnelAction {
    /// List reserved static tunnel slugs
    List {
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// Reserve a static tunnel slug
    Create {
        /// Offline behavior. Buffer returns 202 after storage and replays on reconnect
        #[arg(long, default_value = "reject", value_parser = ["reject", "buffer"])]
        offline_behavior: String,
        /// Slug to reserve
        slug: String,
        /// Display name
        #[arg(long)]
        name: Option<String>,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
    /// Release a static tunnel slug
    Delete {
        /// Static tunnel ID (from `static-tunnel list`)
        static_tunnel_id: String,
        /// Organization ID (overrides the configured default)
        #[arg(short = 'o', long, value_name = "ORG_ID")]
        org: Option<String>,
    },
}

pub async fn execute(action: StaticTunnelAction, json: bool, yes: bool) -> Result<ControlFlow<()>> {
    match action {
        StaticTunnelAction::List { org } => {
            let mut config = config::Config::load()?;
            let organization_id = require_organization(org.clone(), &config)?;
            let token = ensure_valid_token(&mut config).await?;
            let client = ApiClient::with_organization(token, Some(organization_id.clone()))?;
            let tunnels = client.list_static_tunnels(&organization_id).await?;
            if json {
                print_json(&serde_json::json!({
                    "organization_id": organization_id,
                    "tunnels": tunnels
                }))?;
            } else {
                print_context("Organization:", &organization_id);
                print_static_tunnels(&tunnels, org.as_deref());
            }
        }
        StaticTunnelAction::Create {
            slug,
            name,
            org,
            offline_behavior,
        } => {
            let mut config = config::Config::load()?;
            let organization_id = require_organization(org, &config)?;
            let token = ensure_valid_token(&mut config).await?;
            let client = ApiClient::with_organization(token, Some(organization_id.clone()))?;
            let created = client
                .create_static_tunnel(&organization_id, &slug, name.as_deref(), &offline_behavior)
                .await?;
            if json {
                print_json(&serde_json::json!({
                    "organization_id": organization_id,
                    "result": created
                }))?;
            } else {
                print_status_block(
                    OutputStatus::Ok,
                    "STATIC TUNNEL CREATED",
                    &static_tunnel_created_fields(&created, &organization_id),
                );
            }
        }
        StaticTunnelAction::Delete {
            static_tunnel_id,
            org,
        } => {
            let mut config = config::Config::load()?;
            let organization_id = require_organization(org, &config)?;
            if !confirm_destructive_action(
                "DELETE STATIC TUNNEL?",
                &format!("static tunnel {static_tunnel_id}"),
                &organization_id,
                yes,
                json,
            )? {
                return Ok(ControlFlow::Break(()));
            }
            let token = ensure_valid_token(&mut config).await?;
            let client = ApiClient::with_organization(token, Some(organization_id.clone()))?;
            let response = client
                .delete_static_tunnel(&organization_id, &static_tunnel_id)
                .await?;
            if json {
                print_json(&serde_json::json!({
                    "organization_id": organization_id,
                    "slug_id": static_tunnel_id,
                    "status": "deleted",
                    "message": response.message
                }))?;
            } else {
                print_status(OutputStatus::Ok, "STATIC TUNNEL DELETED");
                println!();
                print_field("SLUG/ID", sanitize_terminal_display(&static_tunnel_id));
                print_field(
                    "ORGANIZATION",
                    sanitize_terminal_display(&organization_id).dim(),
                );
                if let Some(message) = response.message {
                    print_field("MESSAGE", sanitize_terminal_display(&message).dim());
                }
            }
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// The `static-tunnel create` confirmation; every value but the labels comes
/// from the API or the user, so each is neutralized before styling.
pub(crate) fn static_tunnel_created_fields(
    created: &api::StaticTunnelCreateResponse,
    organization_id: &str,
) -> Vec<OutputField> {
    let tunnel = &created.static_tunnel;
    let mut fields = vec![
        output_field("ID", sanitize_terminal_display(&tunnel.id)),
        output_field("SLUG", sanitize_terminal_display(&tunnel.slug).bold()),
    ];
    if let Some(mode) = tunnel.offline_behavior.as_deref() {
        fields.push(output_field(
            "OFFLINE",
            match mode {
                "buffer" => "Buffer (HTTP 202), replay on reconnect",
                "reject" => "Reject requests",
                _ => "Unknown",
            },
        ));
    }
    if let Some(count) = tunnel.buffered_count {
        fields.push(output_field("QUEUED", count.to_string()));
    }
    if let Some(name) = tunnel.name.as_deref() {
        fields.push(output_field("NAME", sanitize_terminal_display(name)));
    }
    fields.push(output_field(
        "ORGANIZATION",
        sanitize_terminal_display(organization_id).dim(),
    ));
    if let Some(message) = created.message.as_deref() {
        fields.push(output_field(
            "MESSAGE",
            sanitize_terminal_display(message).dim(),
        ));
    }
    fields
}

fn print_static_tunnels(response: &api::StaticTunnelsResponse, org: Option<&str>) {
    if let Some(assigned) = &response.assigned_url {
        let slug = sanitize_terminal_display(&assigned.slug);
        print_field("ASSIGNED URL", format!("https://{slug}.hook.events"));
        let explicit = (!response.assigned_url_enabled).then_some(assigned.slug.as_str());
        print_field("CONNECT", super::tunnel::connect_command(explicit, org));
        print_field("OFFLINE", "Reject requests");
    } else if response.assigned_url_enabled {
        print_field(
            "ASSIGNED URL",
            "Start a tunnel or claim a generated guest URL to get one.",
        );
    }
    if response.static_tunnels.is_empty() {
        if response.assigned_url.is_some() || response.assigned_url_enabled {
            return;
        }
        print_empty_state(
            "NO STATIC TUNNELS FOUND",
            "Run `hooklistener static-tunnel create <slug>` to reserve one.",
        );
    } else {
        let mut table = new_table(&["ID", "Slug", "Name", "Offline", "Queued"]);
        for tunnel in &response.static_tunnels {
            let name = tunnel.name.as_deref().unwrap_or("");
            table.add_row(vec![
                sanitize_terminal_display(&tunnel.id),
                sanitize_terminal_display(&tunnel.slug),
                sanitize_terminal_display(name),
                sanitize_terminal_display(tunnel.offline_behavior.as_deref().unwrap_or("unknown")),
                tunnel
                    .buffered_count
                    .map_or_else(|| "-".into(), |n| n.to_string()),
            ]);
        }
        println!("{table}");
        if response.static_tunnels.iter().any(|t| {
            t.buffered_count.is_some_and(|n| n > 0)
                || t.offline_behavior.as_deref() == Some("buffer")
        }) {
            println!(
                "Queued requests replay on reconnect. Use --no-replay-buffered to leave them queued."
            );
        }
    }

    print_field(
        "USED",
        if response.limit < 0 {
            format!("{}/unlimited", response.used)
        } else {
            format!("{}/{}", response.used, response.limit)
        }
        .dim(),
    );
}
